import { useEffect, useRef, type ReactNode } from 'react';
import { trapTarget } from './logic';
import { useBackClosesOverlay } from './overlayStack';

/** What Tab reaches in the drawer. */
const STOP = 'a[href], button:not(:disabled), input:not(:disabled):not([type="hidden"]), select:not(:disabled), textarea:not(:disabled), [tabindex="0"]';

/**
 * A navigation sidebar over the view on a narrow viewport. Opening it moves
 * focus to its current row; Tab stays inside it; Esc or a press on the scrim
 * closes it, and focus goes back to the toggle that opened it.
 */
export function Drawer({ onClose, children }: { onClose: () => void; children: ReactNode }) {
  const panel = useRef<HTMLDivElement>(null);
  useBackClosesOverlay(onClose);
  useEffect(() => {
    // A touch press may leave focus on <body>: the toggle then is the one button that says its drawer is open.
    const active = document.activeElement;
    const opener = active instanceof HTMLElement && active !== document.body ? active : document.querySelector<HTMLElement>('button[aria-expanded="true"]');
    const node = panel.current;
    const target = node?.querySelector<HTMLElement>('[aria-current="page"]') ?? node?.querySelector<HTMLElement>('a[href], button, input');
    target?.focus();
    return () => {
      // Only when focus is still in the drawer: a navigation that closed it moved focus on purpose.
      const active = document.activeElement;
      const stillHere = active === null || active === document.body || Boolean(node?.contains(active));
      if (stillHere && opener?.isConnected) opener.focus();
    };
  }, []);
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Tab' && document.querySelector('.kit-popover, .kit-scrim') === null) {
        const stops = [...(panel.current?.querySelectorAll<HTMLElement>(STOP) ?? [])].filter((el) => el.checkVisibility?.() ?? true);
        const at = document.activeElement;
        // Focus on a control the browser does not tab to (an arrow-key row) moves by the browser's own rule.
        if (at instanceof HTMLElement && panel.current?.contains(at) && !stops.includes(at)) return;
        const target = trapTarget(stops, at instanceof HTMLElement ? at : null, e.shiftKey);
        if (target) {
          e.preventDefault();
          target.focus();
        }
        return;
      }
      // One layer for each press: an open menu or dialog closes first.
      if (e.key !== 'Escape' || document.querySelector('.kit-popover, .kit-scrim') !== null) return;
      e.preventDefault();
      onClose();
    };
    document.addEventListener('keydown', onKey);
    return () => document.removeEventListener('keydown', onKey);
  }, [onClose]);
  return (
    <>
      <div className="kit-drawer-scrim" aria-hidden="true" onClick={onClose} />
      <div ref={panel} className="kit-drawer kit-overlay">
        {children}
      </div>
    </>
  );
}
