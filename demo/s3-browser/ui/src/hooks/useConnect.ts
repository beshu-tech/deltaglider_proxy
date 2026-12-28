/**
 * THE sign-in flow: what the server asks for, the form answers, the open-access auto-connect,
 * and the config database recovery. The classic ConnectPage and the new SignInPage render it;
 * neither keeps a copy of a rule.
 */
import { useCallback, useEffect, useRef, useState } from 'react';
import { testConnection, setEndpoint, setCredentials, setBucket, initFromSession, getBucket } from '../s3client';
import { adminLogin, loginAs, isNotAdminDenial, whoami, isConfigDbLocked, recoverDb, browserSessionConnect, openBrowserConnect } from '../adminApi';
import type { ExternalProviderInfo, WhoamiResponse } from '../adminApi';
import { signInChoices } from '../signInChoices';
import { plainError, type PlainError } from '../plainError';
import { readStorage, removeStorage, writeStorage } from '../safeStorage';
import { detectDefaultEndpoint } from '../utils';
import { OPEN_ACCESS_KEY_ID, SIGN_IN_TEXT } from '../signInView';

/** Set on sign-out so open-access mode does not immediately auto-reconnect. */
const SESSION_USER_SIGNED_OUT = 'dg-session-user-signed-out';

function clearSignedOutFlag() {
  removeStorage(SESSION_USER_SIGNED_OUT, 'session');
}

/** What kind of session the connect flow established, decided at the point it's
 *  KNOWN (the loginAs-vs-lift branch) rather than re-derived by the caller. */
export type ConnectOutcome = (
  | { kind: 'admin' } // bootstrap login / IAM admin login-as → full admin GUI
  | { kind: 'filesOnly' } // IAM non-admin browser-lift → browse only
  | { kind: 'open' } // open-access anonymous session
) & {
  /** A sentence for the screen that follows: the sign-in worked, with a catch. */
  warning?: string;
};

export interface ConnectError {
  text: string;
  /** The server's request id: in the hover text, for support, never in the sentence. */
  requestId?: string;
  /** The raw text of an unexpected failure (status, code), behind "Details". */
  details?: string;
}

/** `usersUrl`: where a proxy with no credential left sends the admin who signed in with the password. */
export function useConnect({ onConnect, usersUrl }: { onConnect: (outcome: ConnectOutcome) => void; usersUrl: string }) {
  const [accessKey, setAccessKey] = useState('');
  const [secretKey, setSecretKey] = useState('');
  const [adminPassword, setAdminPassword] = useState('');
  const [loading, setLoading] = useState(false);
  // Synchronous guard: two Enter-triggered calls in one tick both see loading===false.
  const loginInFlight = useRef(false);
  const [error, setErrorState] = useState<ConnectError | null>(null);
  const setError = useCallback((text: string, requestId?: string, details?: string) => {
    setErrorState(text ? { text, requestId, details } : null);
  }, []);
  const [authMode, setAuthMode] = useState<WhoamiResponse['mode'] | null>(null);
  const [externalProviders, setExternalProviders] = useState<ExternalProviderInfo[]>([]);
  const [showAdvanced, setShowAdvanced] = useState(false);
  const [detecting, setDetecting] = useState(true);
  const [openSignedOut, setOpenSignedOut] = useState(false);
  const [showRecovery, setShowRecovery] = useState(false);
  const [recoveryKey, setRecoveryKey] = useState('');
  const [recoveryLoading, setRecoveryLoading] = useState(false);
  const [recoveryError, setRecoveryError] = useState<PlainError | null>(null);
  // Seeded from sessionStorage once: a successful recovery survives a page refresh (whoami() still
  // reports the mismatch until the operator updates the server), so the notice stays. Only the
  // flag is stored: the key is never written to sessionStorage.
  const [keyFound, setKeyFound] = useState<boolean>(() => readStorage('dg-recovered-key', 'session') === '1');

  // The latest `onConnect`: a caller may pass a new function on each render, and that must not restart the detection.
  const onConnectRef = useRef(onConnect);
  onConnectRef.current = onConnect;
  const finish = useCallback((outcome: ConnectOutcome) => {
    clearSignedOutFlag();
    onConnectRef.current(outcome);
  }, []);

  const runOpenModeConnect = useCallback(async (): Promise<{ ok: true } | { ok: false; error: string }> => {
    const endpoint = detectDefaultEndpoint().replace(/\/+$/, '');
    setEndpoint(endpoint);
    const result = await testConnection(endpoint, OPEN_ACCESS_KEY_ID, OPEN_ACCESS_KEY_ID).catch(() => ({ ok: false, error: '' }) as const);
    if (!result.ok) {
      // Surface the server's real reason, not a blanket "backend unreachable".
      const reason = 'error' in result ? result.error : '';
      const looksLocked = /bootstrap|mismatch|recover/i.test(reason || '');
      return {
        ok: false,
        error: looksLocked ? `${reason}. Open Settings (/_/) to recover.` : reason ? `Could not reach the S3 API: ${reason}` : SIGN_IN_TEXT.unreachable,
      };
    }
    if (result.buckets && result.buckets.length > 0) setBucket(result.buckets[0]);
    const ob = await openBrowserConnect({ endpoint, bucket: getBucket() });
    if (!ob.ok) return { ok: false, error: ob.error || 'Could not connect. Try again.' };
    const restored = await initFromSession();
    if (!restored) return { ok: false, error: 'Open session created but credentials could not be restored.' };
    return { ok: true };
  }, []);

  // Detect the auth mode on mount: auto-connect in open mode, the recovery screen on a locked database.
  useEffect(() => {
    let cancelled = false;
    whoami()
      .then(async (info) => {
        if (cancelled) return;
        setAuthMode(info.mode);
        setExternalProviders(info.external_providers || []);
        if (isConfigDbLocked(info)) {
          setShowRecovery(true);
          setDetecting(false);
          return;
        }
        if (info.mode === 'open') {
          if (readStorage(SESSION_USER_SIGNED_OUT, 'session') === '1') {
            setOpenSignedOut(true);
            setDetecting(false);
            return;
          }
          const r = await runOpenModeConnect();
          if (cancelled) return;
          if (!r.ok) {
            setDetecting(false);
            setError(r.error);
            return;
          }
          finish({ kind: 'open' });
          return;
        }
        setDetecting(false);
      })
      .catch(() => {
        if (!cancelled) setDetecting(false);
      });
    return () => {
      cancelled = true;
    };
  }, [finish, runOpenModeConnect, setError]);

  const connect = async () => {
    if (loginInFlight.current) return;
    loginInFlight.current = true;
    setLoading(true);
    setError('');
    try {
      if (signInChoices(authMode).primary === 'password') {
        // Bootstrap mode: login with password, the session provides the S3 keys.
        if (!adminPassword.trim()) {
          setError(SIGN_IN_TEXT.enterPassword);
          return;
        }
        const adminResult = await adminLogin(adminPassword);
        if (!adminResult.ok) {
          setError(adminResult.error || 'Login failed: wrong password.');
          return;
        }
        const info = await whoami();
        if (isConfigDbLocked(info)) {
          setShowRecovery(true);
          return;
        }
        // No credential is left: the session has no S3 keys to hand out. Go to the users page to create one.
        if (info.mode === 'deny_all') {
          clearSignedOutFlag();
          window.location.assign(usersUrl);
          return;
        }
        const restored = await initFromSession();
        if (restored) {
          finish({ kind: 'admin' });
          return;
        }
        setError('Login succeeded but no S3 credentials available. Check server config.');
        return;
      }

      // IAM mode: connect with S3 credentials.
      const cleanEndpoint = detectDefaultEndpoint().replace(/\/+$/, '');
      if (!accessKey.trim() || !secretKey.trim()) {
        setError(SIGN_IN_TEXT.enterKeys);
        return;
      }
      const result = await testConnection(cleanEndpoint, accessKey, secretKey);
      if (!result.ok) {
        setError(result.error || 'The access key ID or the secret access key is wrong.', result.requestId);
        return;
      }
      setEndpoint(cleanEndpoint);
      if (result.buckets && result.buckets.length > 0) setBucket(result.buckets[0]);
      const trimmedAk = accessKey.trim();
      const trimmedSk = secretKey.trim();

      // login-as succeeds only for IAM admins; a 403 (not an admin) falls back to a browse-only session.
      // A 429 or 5xx is no answer about the user: show it, never downgrade to files-only in silence.
      let outcome: ConnectOutcome = { kind: 'admin' };
      const loginAsRes = await loginAs(trimmedAk, trimmedSk);
      if (loginAsRes.ok) {
        if (!(await setCredentials(trimmedAk, trimmedSk))) outcome = { kind: 'admin', warning: SIGN_IN_TEXT.keysNotSaved };
      } else if (!isNotAdminDenial(loginAsRes)) {
        setError(loginAsRes.error);
        return;
      } else {
        outcome = { kind: 'filesOnly' };
        const bc = await browserSessionConnect({ access_key_id: trimmedAk, secret_access_key: trimmedSk, endpoint: cleanEndpoint, bucket: getBucket() });
        if (!bc.ok) {
          setError(bc.error || 'Could not connect. Try again.');
          return;
        }
        if (!(await initFromSession())) {
          setError('Session created but credentials could not be restored.');
          return;
        }
      }
      finish(outcome);
    } catch (e) {
      const plain = plainError(e, 'Could not connect. Try again.');
      setError(plain.text, undefined, plain.details);
    } finally {
      loginInFlight.current = false;
      setLoading(false);
    }
  };

  const reconnectOpen = async () => {
    setError('');
    setLoading(true);
    try {
      clearSignedOutFlag();
      setOpenSignedOut(false);
      const r = await runOpenModeConnect();
      if (!r.ok) {
        setError(r.error);
        setOpenSignedOut(true);
        return;
      }
      finish({ kind: 'open' });
    } finally {
      setLoading(false);
    }
  };

  const recover = async () => {
    if (!recoveryKey.trim()) return;
    setRecoveryLoading(true);
    setRecoveryError(null);
    try {
      const result = await recoverDb(recoveryKey);
      if (result.success) {
        setKeyFound(true);
        writeStorage('dg-recovered-key', '1', 'session');
      } else {
        setRecoveryError(plainError(result.error ?? '', 'The key does not open the database.'));
      }
    } catch (e) {
      setRecoveryError(plainError(e, 'The recovery failed. Try again.'));
    } finally {
      setRecoveryLoading(false);
    }
  };

  const choices = signInChoices(authMode);
  return {
    detecting,
    authMode,
    choices,
    isBootstrap: choices.primary === 'password',
    openSignedOutReconnect: authMode === 'open' && openSignedOut,
    externalProviders,
    showAdvanced,
    setShowAdvanced,
    form: { accessKey, setAccessKey, secretKey, setSecretKey, adminPassword, setAdminPassword },
    loading,
    error,
    connect,
    reconnectOpen,
    recovery: { show: showRecovery, key: recoveryKey, setKey: setRecoveryKey, loading: recoveryLoading, error: recoveryError, keyFound, submit: recover },
  };
}
