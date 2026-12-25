// The state of a mounted storage-confirm host: it answers confirmBroker, one refusal at a time.
import { useCallback, useEffect, useRef, useState } from 'react';
import { registerStorageAsker, type StorageAnswer, type StorageAsk } from './confirmBroker';

export interface StorageAskHost {
  ask: StorageAsk | null;
  isTicked: (token: string) => boolean;
  toggle: (token: string, on: boolean) => void;
  isDowngradeTicked: (subject: string) => boolean;
  toggleDowngrade: (subject: string, on: boolean) => void;
  /** Apply is offered only when every row and every downgrade is ticked. */
  allTicked: boolean;
  apply: () => void;
  cancel: () => void;
}

/** One state for both UIs. A new refusal starts with nothing ticked. */
export function useStorageAskHost(): StorageAskHost {
  const [ask, setAsk] = useState<StorageAsk | null>(null);
  const [ticked, setTicked] = useState<string[]>([]);
  const [downTicked, setDownTicked] = useState<string[]>([]);
  const resolver = useRef<((a: StorageAnswer) => void) | null>(null);
  useEffect(
    () =>
      registerStorageAsker(
        (next) =>
          new Promise<StorageAnswer>((resolve) => {
            resolver.current?.(null);
            resolver.current = resolve;
            setTicked([]);
            setDownTicked([]);
            setAsk(next);
          }),
      ),
    [],
  );
  const finish = useCallback((answer: StorageAnswer) => {
    resolver.current?.(answer);
    resolver.current = null;
    setAsk(null);
  }, []);
  const flip = (list: string[], key: string, on: boolean) => (on ? (list.includes(key) ? list : [...list, key]) : list.filter((x) => x !== key));
  // Every row AND every downgrade: a partial tick only earns another refusal.
  const allTicked = ask !== null && ask.rows.every((r) => ticked.includes(r.token)) && ask.downgrades.every((d) => downTicked.includes(d.subject));
  return {
    ask,
    isTicked: (t) => ticked.includes(t),
    toggle: (t, on) => setTicked((l) => flip(l, t, on)),
    isDowngradeTicked: (s) => downTicked.includes(s),
    toggleDowngrade: (s, on) => setDownTicked((l) => flip(l, s, on)),
    allTicked,
    apply: () => {
      if (ask && allTicked) finish({ storageAll: ask.all, downgrades: downTicked });
    },
    cancel: () => finish(null),
  };
}
