import { createContext, useContext, useEffect, useRef } from 'react';

type Arrived = (bucket: string, prefix: string) => void;

/** What NextFrame shares with the screens inside it. */
export const FrameContext = createContext<{ onArrived: (listener: Arrived) => () => void }>({ onArrived: () => () => {} });

/** Call `listener` when an upload batch put objects into a folder (the screen refreshes it if it shows it). */
export function useUploadsArrived(listener: Arrived) {
  const { onArrived } = useContext(FrameContext);
  const latest = useRef(listener);
  useEffect(() => {
    latest.current = listener;
  });
  useEffect(() => onArrived((b, p) => latest.current(b, p)), [onArrived]);
}
