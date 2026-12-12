import { useEffect, useState, type ReactNode } from 'react';
import { ProgressBar } from 'react-aria-components';
import { Icon, type IconName } from './Icon';

/** HIG: no indicator for a wait under about 3 s; a spinner only after it. */
export const SPINNER_DELAY_MS = 3000;

/** True once `ms` have passed since mount. */
function useAfter(ms: number): boolean {
  const [due, setDue] = useState(ms <= 0);
  useEffect(() => {
    if (ms <= 0) return;
    const t = window.setTimeout(() => setDue(true), ms);
    return () => window.clearTimeout(t);
  }, [ms]);
  return due;
}

/** An indeterminate spinner with a name. */
export function Spinner({ label }: { label: string }) {
  return (
    <ProgressBar isIndeterminate aria-label={label} className="kit-spinner">
      <span className="kit-spinner__ring" aria-hidden="true" />
    </ProgressBar>
  );
}

/** A region that is loading: busy at once, a spinner after the delay. */
export function LoadingState({ label, delayMs = SPINNER_DELAY_MS }: { label: string; delayMs?: number }) {
  const due = useAfter(delayMs);
  return (
    <div className="kit-state" aria-busy="true">
      {due && <Spinner label={label} />}
    </div>
  );
}

/**
 * A placeholder page for an empty space: icon, heading that states the
 * condition, one line that says what to do, and at most one button.
 */
export function Placeholder({ icon, title, description, action }: {
  icon: IconName;
  title: string;
  description?: ReactNode;
  action?: ReactNode;
}) {
  return (
    <div className="kit-state">
      <Icon name={icon} size="lg" />
      <h2 className="kit-state__title">{title}</h2>
      {description !== undefined && <p className="kit-state__text">{description}</p>}
      {action}
    </div>
  );
}
