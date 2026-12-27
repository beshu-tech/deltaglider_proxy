import type { ReactNode } from 'react';
import { showNode, showText } from '../displayText';
import { ProgressBar } from 'react-aria-components';
import { Icon, type IconName } from './Icon';
import { SLOW_WAIT_MS, SLOW_WAIT_TEXT, useAfter } from './slowWait';

/** No indicator for a wait under 600 ms (no flicker); a spinner only after it. */
const SPINNER_DELAY_MS = 600;

/** An indeterminate spinner with a name. */
function Spinner({ label }: { label: string }) {
  return (
    <ProgressBar isIndeterminate aria-label={label} className="kit-spinner">
      <span className="kit-spinner__ring" aria-hidden="true" />
    </ProgressBar>
  );
}

/** A region that is loading: busy at once, a spinner after the delay. `heading`: the page's h1 when the state is the whole page. */
export function LoadingState({ label, heading, delayMs = SPINNER_DELAY_MS }: { label: string; heading?: string; delayMs?: number }) {
  const due = useAfter(delayMs);
  const slow = useAfter(SLOW_WAIT_MS);
  return (
    <div className="kit-state" aria-busy="true">
      {heading !== undefined && <h1 className="kit-sr-only" tabIndex={-1}>{heading}</h1>}
      {due && <Spinner label={label} />}
      {slow && <p className="kit-state__text" role="status">{SLOW_WAIT_TEXT}</p>}
    </div>
  );
}

/**
 * A placeholder page for an empty space: icon, heading that states the
 * condition, one line that says what to do, and at most one button.
 */
export function Placeholder({ icon, title, description, action, level = 2 }: {
  icon: IconName;
  title: string;
  description?: ReactNode;
  action?: ReactNode;
  /** 1 when the placeholder is the whole page (its title is the page's h1). */
  level?: 1 | 2;
}) {
  const Title = level === 1 ? 'h1' : 'h2';
  return (
    <div className="kit-state">
      <Icon name={icon} size="lg" />
      <Title className="kit-state__title" tabIndex={level === 1 ? -1 : undefined}>{showText(title)}</Title>
      {description !== undefined && <p className="kit-state__text">{showNode(description)}</p>}
      {action}
    </div>
  );
}
