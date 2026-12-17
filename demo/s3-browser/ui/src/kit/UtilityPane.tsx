import { useEffect, useId, useRef, useState, type KeyboardEvent, type ReactNode } from 'react';
import { IconButton } from './Button';
import { focusOpener, restoreFocus } from './focus';
import type { PaneMode } from './logic';


const TABBABLE = 'a[href], button:not(:disabled), input:not(:disabled), select:not(:disabled), textarea:not(:disabled), [tabindex]:not([tabindex="-1"])';

/** Over the view, Tab wraps at the pane's ends: the controls under the scrim are out of sight. */
function wrapTab(e: KeyboardEvent<HTMLElement>) {
  if (e.key !== 'Tab') return;
  const stops = [...e.currentTarget.querySelectorAll<HTMLElement>(TABBABLE)];
  if (stops.length === 0) return;
  const first = stops[0];
  const last = stops[stops.length - 1];
  const at = document.activeElement;
  const target = e.shiftKey ? (at === first || !stops.includes(at as HTMLElement) ? last : null) : at === last ? first : null;
  if (!target) return;
  e.preventDefault();
  target.focus();
}

const PANE_CLASS: Record<PaneMode, string> = {
  beside: 'kit-pane kit-pane--beside',
  overlay: 'kit-pane kit-pane--overlay kit-overlay',
  sheet: 'kit-pane kit-pane--sheet kit-overlay',
};


/**
 * A utility pane at the end side, subordinate to the main view (an
 * inspector). Over the view (overlay, sheet) it has a scrim, and Esc or a
 * press on the scrim closes it. Opening it moves focus to its heading;
 * closing it returns focus to where it came from. Over the view, Tab stays
 * in the pane.
 */
export function UtilityPane({ title, mode, onClose, closeLabel, children }: {
  title: ReactNode;
  mode: PaneMode;
  onClose: () => void;
  closeLabel: string;
  children: ReactNode;
}) {
  const headingId = useId();
  const heading = useRef<HTMLHeadingElement>(null);
  // Read in the first render: the menu that opened the pane has closed by the time an effect runs.
  const [opener] = useState(focusOpener);
  useEffect(() => {
    heading.current?.focus();
    return () => queueMicrotask(() => restoreFocus(opener));
  }, [opener]);
  const floating = mode !== 'beside';
  return (
    <>
      {floating && <div className="kit-pane-scrim" aria-hidden="true" onClick={onClose} />}
      <aside aria-labelledby={headingId} className={PANE_CLASS[mode]} onKeyDown={floating ? wrapTab : undefined}>
        <div className="kit-pane__head">
          <h2 id={headingId} ref={heading} tabIndex={-1} className="kit-pane__title">
            {title}
          </h2>
          <IconButton label={closeLabel} icon="close" onPress={onClose} />
        </div>
        {children}
      </aside>
    </>
  );
}
