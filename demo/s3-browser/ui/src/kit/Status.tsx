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

/** A short leading label of one fixed width (Allow, Deny), so the names after it line up. */
export function Badge({ tone, children }: { tone: 'ok' | 'bad'; children: ReactNode }) {
  return (
    <span className="kit-badge" data-tone={tone}>
      {children}
    </span>
  );
}
