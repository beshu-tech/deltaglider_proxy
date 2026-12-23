import { useEffect, useRef, useState } from 'react';
import { checkSession, whoami, loginAs, isNotAdminDenial, type ExternalProviderInfo, type LoginAsResult } from '../../adminApi';
import { getCredentials } from '../../s3client';
import { plainError } from '../../plainError';
import { deniedReasonOf, type DeniedReason } from '../../adminDenial';

export interface AdminGate {
  authed: boolean;
  checkingSession: boolean;
  accessDenied: boolean;
  /** Why the gate says Access Denied. */
  deniedReason: DeniedReason;
  /** Valid session from access-key / open connect — file browser only, not Settings sign-in. */
  s3BrowserSessionOnly: boolean;
  /** The proxy runs with no authentication: no one signs in to browse. */
  openAccess: boolean;
  externalProviders: ExternalProviderInfo[];
  loginError: string;
  setAuthed: (v: boolean) => void;
}

type GateSide = 'classic' | 'next';

// A switch between a classic and a new Settings page remounts the gate: the next one starts from this answer.
let handoff: { from: GateSide; at: string } | null = null;
// The side whose gate is mounted and signed in: in a one-commit swap it is still here when the next gate renders.
let signedInSide: GateSide | null = null;
const here = () => window.location.pathname + window.location.search;

/** The admin GUI session check: every Settings screen, classic or new, renders behind it. */
export function useAdminGate(side: GateSide): AdminGate {
  // Only a gate of the other interface, mounted by the same navigation, takes the answer over.
  const [trusted] = useState(() => {
    const ok = (handoff !== null && handoff.from !== side && handoff.at === here()) || (signedInSide !== null && signedInSide !== side);
    handoff = null;
    return ok;
  });
  const [authed, setAuthed] = useState(trusted);
  const [checkingSession, setCheckingSession] = useState(!trusted);
  const [externalProviders, setExternalProviders] = useState<ExternalProviderInfo[]>([]);
  const [accessDenied, setAccessDenied] = useState(false);
  const [deniedReason, setDeniedReason] = useState<DeniedReason>('no-admin');
  const [s3BrowserSessionOnly, setS3BrowserSessionOnly] = useState(false);
  const [openAccess, setOpenAccess] = useState(false);
  const [loginError, setLoginError] = useState('');

  // Check existing session on mount, or auto-login for IAM admins
  useEffect(() => {
    let cancelled = false;
    // A trusted start checks again quietly: no gate screen unless the answer changed.
    if (!trusted) setCheckingSession(true);
    setAccessDenied(false);
    setS3BrowserSessionOnly(false);

    (async () => {
      const info = await whoami();
      if (cancelled) return;
      setExternalProviders(info.external_providers || []);
      setOpenAccess(info.mode === 'open');

      // A failed probe (5xx, network) is not "no session": fall through to the
      // login gate, which still works, rather than hang on the spinner.
      const session = await checkSession().catch(() => ({ valid: false, admin_gui: false }));
      if (cancelled) return;
      if (session.valid) {
        if (session.admin_gui) {
          if (info.user?.is_admin) {
            setAuthed(true);
          } else {
            setAuthed(false);
            setDeniedReason(deniedReasonOf(info.user?.permissions));
            setAccessDenied(true);
          }
          setCheckingSession(false);
          return;
        }
        // An IAM user who is not an admin: the bootstrap password is not
        // theirs to know, so say what is true instead of asking for it.
        if (info.mode === 'iam' && info.user && !info.user.is_admin) {
          setAuthed(false);
          setDeniedReason(deniedReasonOf(info.user.permissions));
          setAccessDenied(true);
          setCheckingSession(false);
          return;
        }
        // Valid browser S3 session but no admin GUI cookie yet — still allow bootstrap / OAuth
        // login here (open-access and access-key connects both land here).
        setAuthed(false);
        setS3BrowserSessionOnly(true);
        setCheckingSession(false);
        return;
      }

      setAuthed(false);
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
            setAuthed(false);
            setDeniedReason(!result.ok && result.otherAddress ? 'other-address' : 'no-admin');
            setAccessDenied(true);
          } else {
            setAuthed(false);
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
  }, [trusted]);

  // Leaving while signed in: a gate of the other interface at the new URL starts signed in.
  const authedNow = useRef(authed);
  authedNow.current = authed;
  useEffect(() => {
    if (authed) signedInSide = side;
    else if (signedInSide === side) signedInSide = null;
  }, [authed, side]);
  useEffect(() => () => {
    handoff = authedNow.current ? { from: side, at: here() } : null;
    if (signedInSide === side) signedInSide = null;
  }, [side]);

  return { authed, checkingSession, accessDenied, deniedReason, s3BrowserSessionOnly, openAccess, externalProviders, loginError, setAuthed };
}
