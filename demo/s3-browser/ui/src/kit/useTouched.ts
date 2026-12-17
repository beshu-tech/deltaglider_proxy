import { useCallback, useState } from 'react';
import { blurShowsError } from './focus';

/**
 * THE validation model of a form dialog: the action is off while a field is
 * invalid, and a field shows its error only after the user changed or left it.
 */
export function useTouched<K extends string>() {
  const [touched, setTouched] = useState<Partial<Record<K, true>>>({});
  const touch = useCallback((k: K) => {
    if (blurShowsError()) setTouched((t) => (t[k] ? t : { ...t, [k]: true }));
  }, []);
  /** The error to show for `k` now: none until it was touched. */
  const shown = (k: K, error: string | undefined) => (touched[k] ? error : undefined);
  return { touch, shown };
}
