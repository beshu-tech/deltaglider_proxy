import { useRef, useState } from 'react';

/** What a save or a read that a dialog started may do: change or close that dialog, only while it is still open. */
export interface DialogClaim<S> {
  live: () => boolean;
  set: (state: S) => void;
  close: () => void;
}

/** THE state of a row dialog: each open and close starts a new session, and work of an old session changes nothing. */
export function useRowDialog<S>() {
  const [state, setState] = useState<S | null>(null);
  const session = useRef(0);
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
      running.current = false;
      setBusy(false);
      onError(e);
    }
  };
  return { busy, submit };
}
