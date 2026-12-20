import { createContext, useContext, useEffect, useRef } from 'react';
import type { IdentitySummary } from '../identitySummary';

type Arrived = (bucket: string, prefix: string) => void;

/** What NextFrame shares with the screens inside it. */
export const FrameContext = createContext<{
  onArrived: (listener: Arrived) => () => void;
  openGoTo: () => void;
  claimGoToKey: (handler: () => void) => () => void;
  /** Who is signed in (App reads it once; null: no frame told). */
  who: IdentitySummary | null;
}>({ onArrived: () => () => {}, openGoTo: () => {}, claimGoToKey: () => () => {}, who: null });

/** Who is signed in, for the main menu. */
export function useSignedInAs(): IdentitySummary | null {
  return useContext(FrameContext).who;
}

/** While mounted, the Go To key (Ctrl+K) runs `handler` instead of opening Go To… (the docs use it for their own search). */
export function useClaimGoToKey(handler: () => void) {
  const { claimGoToKey } = useContext(FrameContext);
  const latest = useRef(handler);
  useEffect(() => {
    latest.current = handler;
  });
  useEffect(() => claimGoToKey(() => latest.current()), [claimGoToKey]);
}

/** Opens Go To… (the main menu item; the keys open it in NextFrame). */
export function useOpenGoTo(): () => void {
  return useContext(FrameContext).openGoTo;
}

/** Call `listener` when an upload batch put objects into a folder (the screen refreshes it if it shows it). */
export function useUploadsArrived(listener: Arrived) {
  const { onArrived } = useContext(FrameContext);
  const latest = useRef(listener);
  useEffect(() => {
    latest.current = listener;
  });
  useEffect(() => onArrived((b, p) => latest.current(b, p)), [onArrived]);
}
