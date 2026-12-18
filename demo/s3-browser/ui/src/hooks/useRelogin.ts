/**
 * THE "sign in again" prompt of an admin session that expired mid-edit (sessionRelogin.ts): when it
 * opens, what it asks for, the sign-in and its answer. ReloginModal (classic) and ReloginDialog (new) render it.
 */
import { useLayoutEffect, useRef, useState } from 'react';
import { adminLogin, loginAs, whoami } from '../adminApi';
import type { WhoamiResponse } from '../adminApi';
import { plainError, type PlainError } from '../plainError';
import { getCredentials, setCredentials } from '../s3client';
import { registerReloginHandler, type ReloginAnswer } from '../sessionRelogin';
import { signInChoices } from '../signInChoices';

export const RELOGIN_TEXT = {
  title: 'Your session expired',
  intro: 'Sign in again to continue. Your unsaved changes stay on the page, and the step you started runs again. If another user signs in, that step does not run.',
  failed: 'Sign-in failed. Check the credentials and try again.',
} as const;

export function useRelogin() {
  const [open, setOpen] = useState(false);
  const [mode, setMode] = useState<WhoamiResponse['mode']>('bootstrap');
  const [password, setPassword] = useState('');
  const [accessKey, setAccessKey] = useState('');
  const [secretKey, setSecretKey] = useState('');
  const [error, setError] = useState<PlainError | null>(null);
  const [busy, setBusy] = useState(false);
  const resolveRef = useRef<((answer: ReloginAnswer) => void) | null>(null);

  // A layout effect: the prompt is ready in the commit that shows the page, not a task later.
  useLayoutEffect(() => {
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

  const keys = signInChoices(mode).primary === 'keys';
  /** Signs in; the answer goes to the waiting request. Resolves to the error sentence, or null when it worked. */
  const signIn = async (): Promise<PlainError | null> => {
    setBusy(true);
    setError(null);
    try {
      const result = keys ? await loginAs(accessKey.trim(), secretKey) : await adminLogin(password);
      if (!result.ok) {
        const failure = plainError(result.error ?? '', RELOGIN_TEXT.failed);
        setError(failure);
        return failure;
      }
      // Another user empties what the first one read; the new session also needs the keys.
      const before = getCredentials().accessKeyId;
      if (keys) await setCredentials(accessKey.trim(), secretKey);
      finish(keys && before !== accessKey.trim() ? 'other-user' : true);
      return null;
    } catch (e) {
      const failure = plainError(e, RELOGIN_TEXT.failed);
      setError(failure);
      return failure;
    } finally {
      setBusy(false);
    }
  };

  return { open, keys, form: { password, setPassword, accessKey, setAccessKey, secretKey, setSecretKey }, error, busy, signIn, cancel: () => finish(false) };
}
