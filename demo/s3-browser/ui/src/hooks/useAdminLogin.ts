/** THE admin password sign-in of a Settings gate: the classic and the new gate render it. */
import { useState } from 'react';
import { adminLogin } from '../adminApi';
import { initFromSession } from '../s3client';

export const ADMIN_GATE_TEXT = {
  denied: "Your account has no admin rights, so Settings is not available to it. The file browser still works with your account's permissions. To change settings, ask an administrator to grant your account the \"admin\" action.",
  /** The note of a Settings gate over a file-browser session: with open access nobody signed in, so it never says so. */
  browserSession: (openAccess: boolean) =>
    openAccess
      ? 'This proxy is in open access mode, so the file browser needs no sign-in. Use the admin password (or OAuth if configured) below to open an administrator session.'
      : 'You are signed in for S3 browsing only. Use the admin password (or OAuth if configured) below to open a full administrator session.',
  signInCaption: (sso: boolean) => (sso ? 'Sign in to continue.' : 'Enter the admin password to continue.'),
} as const;

export function useAdminLogin({ initialError = '', onAuthed }: { initialError?: string; onAuthed: () => void }) {
  const [password, setPassword] = useState('');
  const [loading, setLoading] = useState(false);
  // An error from the automatic sign-in attempt shows until the next try.
  const [error, setError] = useState(initialError);

  const submit = async () => {
    if (loading) return; // in-flight guard: Enter + form submit must not fire twice
    setLoading(true);
    setError('');
    try {
      const res = await adminLogin(password);
      if (res.ok) {
        onAuthed();
        setPassword('');
        // A bootstrap session may attach S3 credentials (legacy keys or anonymous open access).
        await initFromSession().catch(() => {});
      } else {
        setError(res.error || 'Login failed');
        setPassword('');
      }
    } catch {
      setError('Network error');
    } finally {
      setLoading(false);
    }
  };
  return { password, setPassword, loading, error, submit };
}
