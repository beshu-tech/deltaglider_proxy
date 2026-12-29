import { useEffect, useRef, useState } from 'react';

/** What a save or a read that a dialog started may do: change or close that dialog, only while it is still open. */
export interface DialogClaim<S> {
  live: () => boolean;
  set: (state: S) => void;
  close: () => void;
}

/** THE state of a row dialog: each open, close, new URL row (`key`) and unmount starts a new session, and work of an old session changes nothing. */
export function useRowDialog<S>(key: string | null = null) {
  const [state, setState] = useState<S | null>(null);
  const [shownKey, setShownKey] = useState(key);
  const session = useRef(0);
  if (shownKey !== key) {
    // The URL names another row (or none, after Back): the old session ends with no Cancel.
    session.current += 1;
    setShownKey(key);
    setState(null);
  }
  useEffect(() => {
    const ended = session;
    return () => {
      ended.current += 1;
    };
  }, []);
  const open = (next: S | null) => {
    session.current += 1;
    setState(next);
  };
  const claim = (): DialogClaim<S> => {
    const id = session.current;
    const live = () => session.current === id;
    return { live, set: (next) => live() && setState(next), close: () => live() && open(null) };
  };
  return { state, open, close: () => open(null), claim };
}

/** THE guard of a dialog Save: one save at a time, also for two presses in one frame (a ref, not state). */
export function useSubmit() {
  const [busy, setBusy] = useState(false);
  const running = useRef(false);
  const submit = async (work: () => Promise<void>, onError: (e: unknown) => void) => {
    if (running.current) return;
    running.current = true;
    setBusy(true);
    try {
      await work();
    } catch (e) {
      onError(e);
    } finally {
      running.current = false;
      setBusy(false);
    }
  };
  return { busy, submit };
}
