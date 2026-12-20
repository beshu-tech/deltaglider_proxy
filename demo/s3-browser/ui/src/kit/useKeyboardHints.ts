import { useSyncExternalStore } from 'react';

const COARSE = '(pointer: coarse)';

function subscribe(onChange: () => void): () => void {
  const mq = typeof window.matchMedia === 'function' ? window.matchMedia(COARSE) : null;
  mq?.addEventListener?.('change', onChange);
  return () => mq?.removeEventListener?.('change', onChange);
}

/** False on a touch screen (the primary pointer is coarse): the one switch for every keyboard hint. */
export function useKeyboardHints(): boolean {
  return useSyncExternalStore(
    subscribe,
    () => !(typeof window.matchMedia === 'function' && window.matchMedia(COARSE).matches),
    () => true,
  );
}
