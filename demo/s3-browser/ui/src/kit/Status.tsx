import type { ReactNode } from 'react';
import { Icon } from './Icon';

/** ok: working; warn: works with a problem; bad: does not work; neutral: not known. */
export type StatusTone = 'ok' | 'warn' | 'bad' | 'neutral';

/** A state in words with an icon, so colour is never the only signal. */
export function StatusText({ tone, children }: { tone: StatusTone; children: ReactNode }) {
  return (
    <span className="kit-status" data-tone={tone}>
      {tone === 'ok' && <Icon name="check" />}
      {(tone === 'warn' || tone === 'bad') && <Icon name="warning" />}
      <span>{children}</span>
    </span>
  );
}
