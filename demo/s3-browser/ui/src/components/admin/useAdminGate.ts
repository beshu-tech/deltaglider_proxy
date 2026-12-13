import { useEffect, useState } from 'react';
import { checkSession, whoami, loginAs, isNotAdminDenial, type ExternalProviderInfo, type LoginAsResult } from '../../adminApi';
import { getCredentials } from '../../s3client';
import { plainError } from '../../plainError';

export interface AdminGate {
  authed: boolean;
  checkingSession: boolean;
  accessDenied: boolean;
  /** Valid session from access-key / open connect — file browser only, not Settings sign-in. */
  s3BrowserSessionOnly: boolean;
  externalProviders: ExternalProviderInfo[];
  loginError: string;
  setAuthed: (v: boolean) => void;
}

/** The admin GUI session check: every Settings screen, classic or new, renders behind it. */
export function useAdminGate(): AdminGate {
  const [authed, setAuthed] = useState(false);
  const [checkingSession, setCheckingSession] = useState(true);
  const [externalProviders, setExternalProviders] = useState<ExternalProviderInfo[]>([]);
  const [accessDenied, setAccessDenied] = useState(false);
  const [s3BrowserSessionOnly, setS3BrowserSessionOnly] = useState(false);
  const [loginError, setLoginError] = useState('');

  // Check existing session on mount, or auto-login for IAM admins
  useEffect(() => {
    let cancelled = false;
    setCheckingSession(true);
    setAccessDenied(false);
    setS3BrowserSessionOnly(false);

    (async () => {
      const info = await whoami();
      if (cancelled) return;
      setExternalProviders(info.external_providers || []);

      // A failed probe (5xx, network) is not "no session": fall through to the
      // login gate, which still works, rather than hang on the spinner.
      const session = await checkSession().catch(() => ({ valid: false, admin_gui: false }));
      if (cancelled) return;
      if (session.valid) {
        if (session.admin_gui) {
          if (info.user?.is_admin) {
            setAuthed(true);
          } else {
            setAccessDenied(true);
          }
          setCheckingSession(false);
          return;
        }
        // An IAM user who is not an admin: the bootstrap password is not
        // theirs to know, so say what is true instead of asking for it.
        if (info.mode === 'iam' && info.user && !info.user.is_admin) {
          setAccessDenied(true);
          setCheckingSession(false);
          return;
        }
        // Valid browser S3 session but no admin GUI cookie yet — still allow bootstrap / OAuth
        // login here (open-access and access-key connects both land here).
        setS3BrowserSessionOnly(true);
        setCheckingSession(false);
        return;
      }

      // In IAM mode, attempt auto-login with the current S3 credentials.
      // loginAs will succeed if the user is an IAM admin, or return 403 otherwise.
      if (info.mode === 'iam') {
        const creds = getCredentials();
        const ak = creds.accessKeyId;
        const sk = creds.secretAccessKey;
        if (ak && sk) {
          const result = await loginAs(ak, sk).catch(
            (e): LoginAsResult => ({ ok: false, status: 0, error: plainError(e, 'The proxy does not answer. Check the network connection and try again.').text }),
          );
          if (cancelled) return;
          if (result.ok) {
            setAuthed(true);
          } else if (isNotAdminDenial(result)) {
            setAccessDenied(true);
          } else {
            // Rate limit / server error: not an answer about the user. Show it
            // on the login gate instead of claiming "not an admin".
            setLoginError(result.error);
          }
        }
      }

      if (cancelled) return;
      setCheckingSession(false);
    })();

    return () => { cancelled = true; };
  }, []);

  return { authed, checkingSession, accessDenied, s3BrowserSessionOnly, externalProviders, loginError, setAuthed };
}
