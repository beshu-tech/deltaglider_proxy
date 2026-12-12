import { useEffect, useId, useRef, type ReactNode } from 'react';
import { IconButton } from './Button';
import type { PaneMode } from './logic';


const PANE_CLASS: Record<PaneMode, string> = {
  beside: 'kit-pane kit-pane--beside',
  overlay: 'kit-pane kit-pane--overlay kit-overlay',
  sheet: 'kit-pane kit-pane--sheet kit-overlay',
};


/**
 * A utility pane at the end side, subordinate to the main view (an
 * inspector). Over the view (overlay, sheet) it has a scrim, and Esc or a
 * press on the scrim closes it. Opening it moves focus to its heading;
 * closing it returns focus to where it came from.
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
  const opener = useRef<Element | null>(null);
  useEffect(() => {
    opener.current = document.activeElement;
    heading.current?.focus();
    return () => {
      const back = opener.current;
      if (back instanceof HTMLElement && back.isConnected) back.focus();
    };
  }, []);
  const floating = mode !== 'beside';
  return (
    <>
      {floating && <div className="kit-pane-scrim" aria-hidden="true" onClick={onClose} />}
      <aside aria-labelledby={headingId} className={PANE_CLASS[mode]}>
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
