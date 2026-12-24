// The explicit confirm of a refused downgrade: each subject needs its own tick, and only ticked subjects go in the request.
import { useCallback, useState } from 'react';
import type { EncryptionDowngrade } from './encryptionDowngrade';

export interface DowngradeConfirm {
  /** Every subject that the server listed for this text, in the order of the first listing. */
  rows: EncryptionDowngrade[];
  /** The subjects the user ticked: the only ones a request may confirm. */
  ticked: string[];
  isTicked: (subject: string) => boolean;
  toggle: (subject: string, on: boolean) => void;
  /** The server listed these: they join the rows, ticked or not (a tick is never set here). */
  listed: (list: EncryptionDowngrade[]) => void;
  /** The text changed or the dialog stepped back: nothing stays ticked. */
  reset: () => void;
}

/** One state for both UIs. */
export function useDowngradeConfirm(): DowngradeConfirm {
  const [rows, setRows] = useState<EncryptionDowngrade[]>([]);
  const [ticked, setTicked] = useState<string[]>([]);
  // Stable: a caller may list them in an effect's dependencies.
  const toggle = useCallback((s: string, on: boolean) => setTicked((t) => (on ? (t.includes(s) ? t : [...t, s]) : t.filter((x) => x !== s))), []);
  const listed = useCallback((list: EncryptionDowngrade[]) => setRows((r) => [...r, ...list.filter((d) => !r.some((x) => x.subject === d.subject))]), []);
  const reset = useCallback(() => {
    setRows([]);
    setTicked([]);
  }, []);
  return { rows, ticked, isTicked: (s) => ticked.includes(s), toggle, listed, reset };
}
