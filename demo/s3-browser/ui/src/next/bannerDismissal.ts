import { useState } from 'react';
import { readStorage, writeStorage } from '../safeStorage';

const DISMISSED_KEY = 'dg-banner-dismissed';

/** The disk warning that the user dismissed in this browser session: one state for Settings and Objects. */
export function useBannerDismissal(): { dismissed: string | null; dismiss: (text: string) => void } {
  const [dismissed, setDismissed] = useState(() => readStorage(DISMISSED_KEY, 'session'));
  return {
    dismissed,
    dismiss: (text) => {
      writeStorage(DISMISSED_KEY, text, 'session');
      setDismissed(text);
    },
  };
}
